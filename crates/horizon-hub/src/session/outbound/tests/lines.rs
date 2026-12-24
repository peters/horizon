use std::collections::VecDeque;

use horizon_sync_protocol::{LogApplyOutcome, PanelMirrorState, PanelSyncRequest, ScreenApplyOutcome};

use super::*;
use crate::server::apply_panel_sync_request;

impl Fixture {
    fn ask(&self, cursor: PanelSyncCursor) {
        let request = PanelSyncRequest { cursors: vec![cursor] };
        self.state(|st| apply_panel_sync_request(st, CLIENT, request));
    }
}

fn position(panel: &str, epoch: u64, acked_line_no: u64) -> PanelSyncCursor {
    PanelSyncCursor {
        node_id: NODE.into(),
        panel_id: panel.into(),
        epoch,
        acked_line_no,
        known_screen_rev: 1,
        ..Default::default()
    }
}

fn batches<'a>(steps: &'a [Vec<EnvelopePayload>], panel: &str) -> Vec<&'a LineLogBatch> {
    let batches = steps.iter().flatten().filter_map(|payload| match payload {
        EnvelopePayload::LineLogBatch(batch) => Some(batch),
        _ => None,
    });
    batches.filter(|batch| batch.panel_id == panel).collect()
}

/// What a client does with the terminal of one panel. It asks for nothing again.
fn mirror(steps: &[Vec<EnvelopePayload>], panel: &str) -> PanelMirrorState {
    let mut mirror = PanelMirrorState::new(NODE, panel);
    for payload in steps.iter().flatten() {
        match payload {
            EnvelopePayload::LineLogBatch(batch) if batch.panel_id == panel => {
                let outcome = mirror.apply_line_log_batch(batch);
                assert!(matches!(outcome, LogApplyOutcome::Applied { .. }), "{outcome:?}");
            }
            EnvelopePayload::ScreenSnapshot(screen) if screen.panel_id == panel => {
                let outcome = mirror.apply_screen_snapshot(screen);
                assert!(
                    matches!(
                        outcome,
                        ScreenApplyOutcome::Applied {
                            catch_up_from: None,
                            ..
                        }
                    ),
                    "{outcome:?}"
                );
            }
            _ => {}
        }
    }
    assert_eq!(mirror.needs_catch_up(), None);
    mirror
}

#[test]
fn lines_come_in_order_and_the_stored_screen_after_them() {
    let client = fixture();
    client.store_log("p-1", 1, 500, 500);
    client.store_log("p-2", 1, 500, 500);
    client.see("p-1");
    client.follow("p-2");
    client.document("p-3", 6, LARGE);

    let steps = client.all_steps();
    assert!(steps.len() > 4, "{} steps", steps.len());
    let seen = mirror(&steps, "p-1");
    assert_eq!((seen.tail_line_no(), seen.known_screen_rev()), (500, 1));
    let batches = batches(&steps, "p-2");
    assert_eq!(batches.len(), 6, "a batch holds 48 KiB of text at most");
}

/// A step ends after two batches, so the turns of the panels go on in the next step.
#[test]
fn panels_with_long_histories_take_turns() {
    let client = fixture();
    for panel in PANELS {
        client.store_log(panel, 1, 500, 500);
        client.follow(panel);
    }

    let steps = client.all_steps();
    let turns: Vec<&str> = steps
        .iter()
        .flatten()
        .filter_map(|payload| match payload {
            EnvelopePayload::LineLogBatch(batch) => Some(batch.panel_id.as_str()),
            _ => None,
        })
        .collect();
    assert!(steps.len() > PANELS.len(), "{} steps", steps.len());
    assert_eq!(turns.len(), 18);
    for round in turns.chunks(PANELS.len()) {
        assert_eq!(round, PANELS);
    }
}

#[test]
fn lines_of_an_old_epoch_never_follow_a_screen_of_a_newer_one() {
    let client = fixture();
    client.store_log("p-1", 1, 800, 300);
    client.follow("p-1");
    let mut steps = vec![client.step()];
    let sent: usize = batches(&steps, "p-1").iter().map(|batch| batch.lines.len()).sum();
    assert!(sent < 800, "the next steps have the rest");
    client.see("p-1");

    client.live_screen(screen("p-1", 2, 1, 0));
    steps.extend(client.all_steps());
    let seen = mirror(&steps, "p-1");
    assert_eq!((seen.epoch(), seen.known_screen_rev()), (2, 1));
}

/// The live screen names the last line before the client has it, so the client asks after each batch.
#[test]
fn a_client_that_asks_during_a_catch_up_gets_each_line_once() {
    let client = fixture();
    client.store_log("p-1", 1, 800, 300);
    client.see("p-1");
    client.live_screen(screen("p-1", 1, 2, 800));

    let mut seen = PanelMirrorState::new(NODE, "p-1");
    let (mut lines, mut requests) = (0, 0);
    let mut on_the_way = VecDeque::from(client.step());
    while let Some(payload) = on_the_way.pop_front() {
        match payload {
            EnvelopePayload::LineLogBatch(batch) => {
                lines += batch.lines.len();
                let _ = seen.apply_line_log_batch(&batch);
            }
            EnvelopePayload::ScreenSnapshot(screen) => {
                let _ = seen.apply_screen_snapshot(&screen);
            }
            _ => {}
        }
        if let Some(cursor) = seen.needs_catch_up() {
            requests += 1;
            client.ask(cursor);
        }
        if on_the_way.len() < 2 {
            on_the_way.extend(client.step());
        }
    }
    assert_eq!((seen.tail_line_no(), seen.needs_catch_up()), (800, None));
    assert!(requests > 3, "{requests} requests");
    assert_eq!(lines, 800, "the hub sent lines again that were on their way");
}

#[test]
fn a_client_that_lost_lines_gets_them_again() {
    let client = fixture();
    client.store_log("p-1", 1, 500, 500);
    client.see("p-1");
    assert_eq!(mirror(&client.all_steps(), "p-1").tail_line_no(), 500);

    let first_line_after = |epoch, line| {
        client.ask(position("p-1", epoch, line));
        batches(&client.all_steps(), "p-1")
            .first()
            .map(|batch| batch.start_line_no)
    };
    assert_eq!(first_line_after(1, 100), None, "the client moves forward");
    assert_eq!(first_line_after(1, 300), None, "the client moves forward");
    assert_eq!(first_line_after(1, 300), Some(300), "the same position again");
    assert_eq!(first_line_after(1, 200), Some(200), "an earlier position");

    client.store_log("p-1", 2, 400, 100);
    assert_eq!(batches(&client.all_steps(), "p-1").len(), 1);
    assert_eq!(first_line_after(1, 400), None, "the newer epoch is on its way");
    assert_eq!(first_line_after(2, 0), None, "the client moves to the newer epoch");
    assert_eq!(first_line_after(2, 0), Some(0), "the client has no lines");

    client.ask(position("p-1", 2, 0));
    assert_eq!(first_line_after(2, 300), Some(300), "the hub is behind the client");
}

/// The live screen of a new epoch comes before its lines. The answer of the client has its window.
#[test]
fn a_new_epoch_with_a_long_history_keeps_the_window_of_the_client() {
    let lines_after_the_answer = |answer_after_a_read: bool| {
        let client = fixture();
        client.store_log("p-1", 1, 100, 100);
        client.see("p-1");
        assert_eq!(mirror(&client.all_steps(), "p-1").tail_line_no(), 100);

        client.live_screen(screen("p-1", 2, 1, 2_000));
        if answer_after_a_read {
            client.store_log("p-1", 2, 2_000, 100);
            let first_read = [client.step()];
            let sent: usize = batches(&first_read, "p-1").iter().map(|batch| batch.lines.len()).sum();
            assert!(
                (1..1_744).contains(&sent),
                "{sent} lines, and more than the window must still go out"
            );
        } else {
            assert_eq!(client.step().len(), 1, "only the screen");
        }
        client.ask(PanelSyncCursor {
            max_catchup_lines: 256,
            ..position("p-1", 2, 0)
        });
        client.store_log("p-1", 2, 2_000, 100);
        let steps = client.all_steps();
        let batches = batches(&steps, "p-1");
        let lines: usize = batches.iter().map(|batch| batch.lines.len()).sum();
        (batches[0].start_line_no, lines)
    };
    assert_eq!(lines_after_the_answer(false), (1_744, 256), "no line was out");
    assert_eq!(lines_after_the_answer(true), (1_744, 256), "some lines were out");
}

#[test]
fn a_request_for_a_window_that_is_on_its_way_sends_no_line_again() {
    let client = fixture();
    client.store_log("p-1", 1, 2_000, 100);
    client.see("p-1");
    let window = PanelSyncCursor {
        max_catchup_lines: 256,
        ..position("p-1", 0, 0)
    };
    client.ask(window.clone());
    assert_eq!(batches(&client.all_steps(), "p-1")[0].start_line_no, 1_744);

    // The client saw a screen before the lines. Ten more lines came to the hub.
    client.ask(PanelSyncCursor { epoch: 1, ..window });
    client.store_log("p-1", 1, 2_010, 100);
    let steps = client.all_steps();
    assert_eq!(batches(&steps, "p-1")[0].start_line_no, 2_000);
}

#[test]
fn a_panel_that_comes_back_to_the_board_gets_its_lines_again() {
    let client = fixture();
    client.store_log("p-1", 1, 500, 500);
    client.see("p-1");
    assert_eq!(mirror(&client.all_steps(), "p-1").tail_line_no(), 500);

    client.slot(|slot| slot.push_board(BoardSummary::default()));
    let _ = client.all_steps();
    // The client dropped the lines with the panel. The next screen names them.
    let mut shown = PanelMirrorState::new(NODE, "p-1");
    let _ = shown.apply_screen_snapshot(&screen("p-1", 1, 2, 500));
    client.ask(shown.needs_catch_up().expect("the client asks for the lines"));
    for batch in batches(&client.all_steps(), "p-1") {
        let _ = shown.apply_line_log_batch(batch);
    }
    assert_eq!((shown.tail_line_no(), shown.needs_catch_up()), (500, None));
}
