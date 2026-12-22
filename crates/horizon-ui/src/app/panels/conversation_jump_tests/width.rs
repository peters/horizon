//! The width of the text changes: the outline appears, or the person drags the
//! edge of the panel across a step of the text size.

use std::fmt::Write as _;

use horizon_core::PanelKind;

use super::agent::{self, Agent};
use super::rig::{Rig, Setup};
use super::{crossed_matrix, matrix, reply_rows, run_matrix, start};

/// Replies of an agent that works without a message of the person.
fn unasked_replies(range: std::ops::RangeInclusive<usize>) -> String {
    let mut out = String::new();
    for reply in range {
        let _ = write!(out, "● Survey {reply:04} of the outer pier.\r\n\r\n");
        for row in 1..=6 {
            let _ = write!(out, "  - Point {reply:04}-{row:02} holds a clear mark.\r\n");
        }
        out.push_str("\r\n");
    }
    out
}

fn start_unasked(setup: Setup) -> (Agent, Rig) {
    let mut agent = Agent::with_turns(0);
    agent.transcript.push_str(&unasked_replies(1..=40));
    let payload = agent.start("");
    let rig = Rig::new(PanelKind::Claude, setup, payload.as_bytes());
    (agent, rig)
}

fn first_message(agent: &mut Agent, rig: &mut Rig, setup: Setup) {
    let bytes = agent.commit(&agent::prompt("Count the north end again."), &agent::status(1));
    rig.write(&bytes);
    let bytes = agent.commit(&reply_rows(12), "");
    rig.write(&bytes);
    // The outline has its space from about 1300 points at 100 %.
    let has_outline = setup.width >= 16.0 * f32::from(setup.text_percent);
    assert_eq!(
        rig.column_changes.len(),
        usize::from(has_outline),
        "the text gets its new width one time: {:?}",
        rig.column_changes
    );
}

#[test]
fn the_first_message_opens_the_outline_and_does_not_move_a_reader() {
    matrix("first message, higher up", |setup| {
        let (mut agent, mut rig) = start_unasked(setup);
        rig.read_higher(1500.0);
        first_message(&mut agent, &mut rig, setup);
        rig
    });
}

#[test]
fn the_first_message_opens_the_outline_and_keeps_the_end_in_view() {
    crossed_matrix("first message, at the end", |setup| {
        let (mut agent, mut rig) = start_unasked(setup);
        first_message(&mut agent, &mut rig, setup);
        assert!(rig.view().is_following_tail());
        rig
    });
}

/// The widest panel, the narrowest panel and the text size of one drag. The
/// first two cross the start and the end of the outline at 100 % and 150 %, the
/// others cross the steps of the text size.
const DRAGS: [(f32, f32, u16); 5] = [
    (1700.0, 1240.0, 100),
    (2560.0, 1880.0, 150),
    (3000.0, 1760.0, 100),
    (3000.0, 2660.0, 150),
    (900.0, 380.0, 100),
];

fn drags(name: &str, scenario: impl Fn(&mut Rig, f32, f32)) {
    let setups = DRAGS.into_iter().map(|(width, _, text_percent)| (width, text_percent));
    run_matrix(name, setups, |setup| {
        let (_, narrow, _) = DRAGS
            .into_iter()
            .find(|(width, _, percent)| width.to_bits() == setup.width.to_bits() && *percent == setup.text_percent)
            .expect("a drag");
        let (_agent, mut rig) = start(setup, super::TURNS);
        scenario(&mut rig, setup.width, narrow);
        rig
    });
}

#[test]
fn a_slow_drag_of_the_panel_edge_keeps_the_row_of_a_reader() {
    drags("slow drag, higher up", |rig, wide, narrow| {
        rig.read_higher(1500.0);
        rig.drag_width(narrow, 20.0);
        rig.run_to_rest();
        rig.drag_width(wide, 20.0);
        rig.run_to_rest();
    });
}

/// The rows between can wrap in another way, so only the return is compared.
#[test]
fn a_slow_drag_and_back_returns_a_reader_to_the_same_row() {
    drags("slow drag and back, higher up", |rig, wide, narrow| {
        rig.read_higher(1500.0);
        let before = rig.last_sample();
        for _ in 0..2 {
            rig.intended(|rig| {
                rig.drag_width(narrow, 20.0);
                rig.drag_width(wide, 20.0);
            });
        }
        rig.compare_with(&before);
    });
}

#[test]
fn a_slow_drag_of_the_panel_edge_keeps_the_end_in_view() {
    drags("slow drag, at the end", |rig, wide, narrow| {
        rig.intended(|rig| {
            rig.drag_width(narrow, 20.0);
            rig.drag_width(wide, 20.0);
        });
        assert!(rig.view().is_following_tail());
    });
}

/// One long running turn: the last page of the new copy has no message of the person.
fn long_turn(rig: &mut Rig, agent: &mut Agent) {
    for step in 1..=2 {
        let bytes = agent.redraw(&agent::status(step));
        rig.write(&bytes);
    }
    assert!(
        rig.column_changes.is_empty(),
        "the text changed its width: {:?}",
        rig.column_changes
    );
}

fn start_long_turn(setup: Setup) -> (Agent, Rig) {
    let (mut agent, mut rig) = start(setup, 4);
    for part in 0..10 {
        let bytes = agent.commit(&unasked_replies(part * 40 + 1..=part * 40 + 40), &agent::status(1));
        rig.write(&bytes);
    }
    rig.jumps.clear();
    (agent, rig)
}

#[test]
fn a_redraw_of_a_long_turn_does_not_change_the_width_for_a_reader() {
    matrix("long turn, redraw, higher up", |setup| {
        let (mut agent, mut rig) = start_long_turn(setup);
        rig.read_higher(900.0);
        long_turn(&mut rig, &mut agent);
        rig
    });
}

#[test]
fn a_redraw_of_a_long_turn_does_not_change_the_width_at_the_end() {
    crossed_matrix("long turn, redraw, at the end", |setup| {
        let (mut agent, mut rig) = start_long_turn(setup);
        long_turn(&mut rig, &mut agent);
        assert!(rig.view().is_following_tail());
        rig
    });
}
