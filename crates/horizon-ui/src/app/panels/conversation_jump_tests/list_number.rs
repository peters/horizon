//! agy draws the first digit of `10.` one step before the rest. The number
//! column gets wider with item 10, so a row that just fitted can wrap then.

use std::fmt::Write as _;

use horizon_core::PanelKind;

use super::agent::{Agent, Program, other_prompt};
use super::crossed_matrix;
use super::rig::{Rig, Setup};

/// Rows below item 9. Each is one letter longer than the row before it, so one
/// of them just fits at each width of the panel.
const ROWS: usize = 24;

const STATUS: &str = "\x1b[33m⡿\x1b[39m Generating...\r\n\r\n";

/// The letters of the first row. The last row is too long for one line.
fn first_length(setup: Setup) -> usize {
    match (setup.width < 500.0, setup.width < 1_000.0, setup.text_percent > 100) {
        (true, _, false) => 30,
        (true, _, true) => 16,
        (_, true, false) => 82,
        (_, true, true) => 50,
        (_, _, false) => 92,
        (_, _, true) => 88,
    }
}

fn list(setup: Setup) -> String {
    let mut out = String::from("  The boats leave in this order.\r\n\r\n");
    for number in 1..=9 {
        let _ = write!(out, "  {number}. Boat {number:02} at pier {number}.\r\n");
    }
    for row in 0..ROWS {
        let words = format!("Row {row:02} ");
        let length = first_length(setup) + row;
        let _ = write!(
            out,
            "      • {words}{}\r\n",
            "sea ".repeat(length)[..length - words.len()].trim_end()
        );
    }
    out
}

#[test]
fn the_first_digit_of_the_next_number_does_not_move_the_text() {
    crossed_matrix("first digit of item 10, agy", |setup| {
        let mut agent = Agent::of_program(Program::Agy, 20);
        let payload = agent.start("");
        let mut rig = Rig::high(PanelKind::Agy, setup, payload.as_bytes());
        let turn = format!(
            "{}{}",
            other_prompt(Program::Agy, "Turn 0021: list the boats."),
            list(setup)
        );
        rig.write(&agent.commit(&turn, STATUS));
        for last in ["  1", "  10. Boat", "  10. Boat 10 at pier 10."] {
            rig.write_part(&agent.draw(&format!("{last}\r\n{STATUS}")));
            rig.run_frames(20);
        }
        rig
    });
}
