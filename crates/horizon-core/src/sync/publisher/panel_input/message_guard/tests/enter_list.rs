//! The list of the texts that wait for their Enter: one result for each, and the order of the inputs behind them
//! (SYNC-28, SYNC-183).
use super::submit::{Ended, ended, field, message, paste};
use super::*;
use crate::sync::publisher::panel_input::delayed_enter::{DelayedEnter, MAX_DELAYED_ENTERS};
use crate::sync::publisher::panel_input::{Hold, MAX_HELD_PER_PANEL};
use crate::sync::{SyncInboundBoardAction, SyncNodeCatalog};
use horizon_sync_protocol::{BoardAction, BoardActionKind, SetAgentModelAction};

const ENTER_TIME: Duration = Duration::from_millis(250);
const JUST_BEFORE: Duration = Duration::from_millis(249);
const MOMENT: Duration = Duration::from_millis(1);
pub(super) const LIST_FULL: &str = "too many messages wait for their Enter; send again in a moment";
const REPLY_LEFT: &str = "the prompt closed before the Enter; the reply stands in the input field";

fn open_prompt() -> SyncActivePrompt {
    SyncActivePrompt {
        prompt_id: "prompt:p1:1".into(),
        label: "Continue?".into(),
        approve_bytes: b"yes\r".to_vec(),
        reject_bytes: b"no\r".to_vec(),
    }
}

fn reply(input_seq: u64) -> ClientInput {
    ClientInput {
        input_seq,
        payload: Some(ClientInputPayload::PromptAction(PromptAction {
            prompt_id: open_prompt().prompt_id,
            decision: PromptDecision::Approve as i32,
            reply_text: String::new(),
        })),
        ..raw(b"", false)
    }
}

pub(super) fn numbered(input_seq: u64, input: ClientInput) -> ClientInput {
    ClientInput { input_seq, ..input }
}

pub(super) fn from_device(device_id: &str, input: ClientInput) -> ClientInput {
    ClientInput {
        device_id: device_id.into(),
        ..input
    }
}

pub(super) fn is_held(hold: &Hold) -> bool {
    matches!(hold, Hold::Held)
}

fn passes(hold: &Hold) -> bool {
    matches!(hold, Hold::Deliver(_))
}

fn model_change() -> SyncInboundBoardAction {
    SyncInboundBoardAction {
        device_id: "away-2".into(),
        input_seq: 90,
        action: BoardAction {
            action: Some(BoardActionKind::SetAgentModel(SetAgentModelAction {
                panel_id: "p1".into(),
                model_id: "model-a".into(),
                effort: "high".into(),
                ..Default::default()
            })),
        },
    }
}

impl Home {
    fn with_prompt() -> Self {
        let mut home = Self::new(PanelKind::Shell, "Continue?");
        home.panel.active_prompt = Some(open_prompt());
        home
    }

    /// Fill the list with replies on other panels.
    pub(super) fn fill_the_list(&mut self) {
        for input_seq in 1..=MAX_DELAYED_ENTERS as u64 {
            let input = ClientInput {
                target_panel_id: format!("other-{input_seq}"),
                ..reply(input_seq)
            };
            let handle = self.terminal.sync_handle();
            let typed = handle.input_count();
            let entry = DelayedEnter::for_reply(&input, "prompt:other:1", handle, typed, None, b"\r", self.now);
            self.held.wait_for_enter(entry);
        }
    }

    /// The sequence number of the next input that the queue behind a text gives back now.
    fn next_released(&mut self) -> Option<u64> {
        let released = self.held.pop_next_due_release(self.now)?;
        Some(released.input.input_seq)
    }
}

#[test]
fn sync_prompt_reply_reports_delivered_only_after_its_enter() {
    let mut home = Home::with_prompt();
    assert_eq!(home.submit(&reply(1)), None);
    assert_eq!(home.writes(), b"yes");
    assert!(home.pass(JUST_BEFORE).is_empty());
    assert_eq!(home.writes(), b"yes");
    assert_eq!(home.pass(MOMENT), [ended(InputOutcome::Delivered, "")]);
    assert_eq!(home.writes(), b"yes\r");
    assert!(home.pass(Duration::from_secs(60)).is_empty());
    assert_eq!(home.writes(), b"yes\r");
}

#[test]
fn pending_prompt_submit_drops_when_prompt_resolves_before_due() {
    let next_prompt = SyncActivePrompt {
        prompt_id: "prompt:p1:2".into(),
        ..open_prompt()
    };
    for after in [None, Some(next_prompt)] {
        let mut home = Home::with_prompt();
        assert_eq!(home.submit(&reply(1)), None);
        home.panel.active_prompt = after;
        assert!(home.pass(JUST_BEFORE).is_empty());
        assert_eq!(home.pass(MOMENT), [ended(InputOutcome::PromptStale, REPLY_LEFT)]);
        assert!(home.pass(Duration::from_secs(60)).is_empty());
        assert_eq!(home.writes(), b"yes", "no Enter goes to what is open now");
    }
}

#[test]
fn sync_prompt_reply_to_an_ended_terminal_gives_a_result() {
    let mut home = Home::with_prompt();
    assert_eq!(home.submit(&reply(1)), None);
    let _ = home.terminal.shutdown_with_timeout(Duration::from_secs(2));
    assert_eq!(home.pass(ENTER_TIME), [ended(InputOutcome::TargetMissing, "")]);
}

#[test]
fn sync_full_enter_list_refuses_the_next_text_and_loses_no_result() {
    let full = Some(ended(InputOutcome::Refused, LIST_FULL));
    let mut home = Home::with_prompt();
    home.fill_the_list();
    assert_eq!(home.submit(&reply(100)), full);
    assert!(home.writes().is_empty(), "the text of the refused reply stays out too");

    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    home.fill_the_list();
    assert_eq!(home.submit(&message("Check the parcel")), full);
    assert!(home.writes().is_empty());

    let catalog = SyncNodeCatalog::default();
    assert!(home.held.finish_due_enters(home.now, Some(&catalog)).is_empty());
    home.wait(ENTER_TIME);
    let results = home.held.finish_due_enters(home.now, Some(&catalog));
    let answered: Vec<u64> = results.iter().map(|status| status.input_seq).collect();
    assert_eq!(answered, (1..=MAX_DELAYED_ENTERS as u64).collect::<Vec<_>>());
    assert!(home.writes().is_empty());
    assert_eq!(
        home.submit(&message("Check the parcel")),
        None,
        "the list has room again"
    );
}

/// The hub sends an input again after the link of the home came back.
#[test]
fn sync_repeat_of_a_text_that_waits_for_its_enter_is_not_typed_again() {
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    let input = numbered(7, message("Check the parcel"));
    assert_eq!(home.submit(&input), None);
    assert!(is_held(&home.held.try_hold_at(input.clone(), home.now)));
    assert!(is_held(
        &home.held.try_hold_at(numbered(8, raw(b"\r", false)), home.now)
    ));
    assert!(is_held(&home.held.try_hold_at(input, home.now)));

    home.show(&field(PanelKind::Claude, "Check the parcel"));
    assert_eq!(home.pass(ENTER_TIME), [ended(InputOutcome::Delivered, "")]);
    assert_eq!(
        home.next_released(),
        Some(8),
        "the repeat did not wait beside its first copy"
    );
    assert_eq!(home.next_released(), None);
    assert_eq!(home.writes(), [paste("Check the parcel"), b"\r".to_vec()].concat());
}

#[test]
fn sync_inputs_behind_a_text_wait_for_its_enter_and_keep_their_order() {
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    assert_eq!(home.submit(&numbered(1, message("Check the parcel"))), None);
    let behind = [
        numbered(2, message("Write its weight")),
        from_device("away-2", numbered(3, raw(b"\r", false))),
        reply(4),
    ];
    for input in behind {
        assert!(is_held(&home.held.try_hold_at(input, home.now)));
    }
    let elsewhere = ClientInput {
        target_panel_id: "p2".into(),
        ..numbered(5, raw(b"\r", false))
    };
    assert!(passes(&home.held.try_hold_at(elsewhere, home.now)));
    assert_eq!(home.next_released(), None);

    // The text gets no Enter. The inputs behind it go through their own checks then.
    let without_enter = home.pass(Duration::from_secs(5));
    assert_eq!(without_enter.len(), 1);
    assert_eq!(without_enter[0].0, InputOutcome::NotSubmitted);
    let released: Vec<Option<u64>> = (0..4).map(|_| home.next_released()).collect();
    assert_eq!(released, [Some(2), Some(3), Some(4), None]);
    assert_eq!(home.writes(), paste("Check the parcel"));
}

/// The person types in the terminal itself. Their keys go out now, and the text gets no Enter after them.
#[test]
fn sync_direct_terminal_input_passes_a_text_that_waits_for_its_enter() {
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    assert_eq!(home.submit(&numbered(1, message("Check the parcel"))), None);
    home.show(&field(PanelKind::Claude, "Check the parcel"));
    let direct = numbered(2, raw(b"x", true));
    assert!(passes(&home.held.try_hold_at(direct.clone(), home.now)));
    assert_eq!(home.input(&direct), Ok(()));
    let results: Vec<Ended> = home.pass(ENTER_TIME);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, InputOutcome::NotSubmitted);
    assert_eq!(home.writes(), [paste("Check the parcel"), b"x".to_vec()].concat());
}

#[test]
fn sync_direct_terminal_input_keeps_its_place_behind_its_own_device_and_a_model_change() {
    let direct = |device, seq| from_device(device, numbered(seq, raw(b"x", true)));
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    assert_eq!(home.submit(&numbered(1, message("Check the parcel"))), None);
    assert!(is_held(
        &home.held.try_hold_at(numbered(2, raw(b"\r", false)), home.now)
    ));
    assert!(is_held(&home.held.try_hold_at(direct("away-1", 3), home.now)));
    assert!(passes(&home.held.try_hold_at(direct("away-2", 4), home.now)));

    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    assert_eq!(home.submit(&numbered(1, message("Check the parcel"))), None);
    let key = ("away-2".to_owned(), 90);
    let model_change = home.held.begin_or_defer(key, model_change(), 999_999, home.now);
    assert!(model_change.is_none(), "the model change waits for the Enter");
    assert!(is_held(&home.held.try_hold_at(direct("away-2", 91), home.now)));
}

#[test]
fn sync_model_change_waits_for_the_enter_of_a_text() {
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    assert_eq!(home.submit(&message("Check the parcel")), None);
    let key = ("away-2".to_owned(), 90);
    assert!(
        home.held
            .begin_or_defer(key.clone(), model_change(), 999_999, home.now)
            .is_none()
    );
    assert!(home.held.take_ready_board_actions(home.now).is_empty());

    home.show(&field(PanelKind::Claude, "Check the parcel"));
    assert_eq!(home.pass(ENTER_TIME), [ended(InputOutcome::Delivered, "")]);
    assert!(is_held(&home.held.try_hold_at(numbered(2, message("Next")), home.now)));
    let ready = home.held.take_ready_board_actions(home.now);
    assert_eq!(ready.len(), 1, "the model change starts after the Enter");
    assert_eq!(home.next_released(), None);
    home.held.finish_and_queue(&key, home.now);
    assert_eq!(home.next_released(), Some(2));
}

#[test]
fn sync_full_queue_behind_a_text_names_the_enter() {
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    assert_eq!(home.submit(&message("Check the parcel")), None);
    for seq in 1..=MAX_HELD_PER_PANEL as u64 {
        assert!(is_held(
            &home.held.try_hold_at(numbered(seq, raw(b"\r", false)), home.now)
        ));
    }
    let next = numbered(100, raw(b"\r", false));
    assert!(matches!(home.held.try_hold_at(next, home.now), Hold::Full(_)));
    assert_eq!(home.held.full_detail("p1"), LIST_FULL);
}

/// Another hub does not know the requests of the last one, so nobody would read a result.
#[test]
fn sync_changed_hub_store_ends_the_wait_without_an_enter() {
    let mut home = Home::new(PanelKind::Claude, &field(PanelKind::Claude, ""));
    assert_eq!(home.submit(&message("Check the parcel")), None);
    assert!(is_held(&home.held.try_hold_at(numbered(2, raw(b"x", false)), home.now)));
    home.show(&field(PanelKind::Claude, "Check the parcel"));
    home.held.drop_delayed_enters(home.now);
    assert!(home.pass(Duration::from_secs(60)).is_empty());
    assert_eq!(home.writes(), paste("Check the parcel"));
    assert_eq!(home.next_released(), Some(2));
}
